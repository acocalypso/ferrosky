// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { cleanup, fireEvent, render, screen } from "@testing-library/svelte";
import { afterEach, describe, expect, it, vi } from "vitest";
import { session } from "$core/session.svelte";
import { fakeFetch, fakeSocket, json, type Call } from "$core/testing";
import { isNewer, matches, newest, sortFiles, type Entry } from "./plugin-store.svelte";
import Plugins from "./Plugins.svelte";

const release = (version: string, compatible = true) => ({ version, compatible, ferrosky: ">=0.2", protocol: 1, targets: [] });
const entry = (id: string, releases = [release("1.0.0")], installed: string | null = null): Entry => ({
  id,
  repository: `https://github.com/someone/${id}`,
  owner: "someone",
  description: "Counts stars",
  categories: ["imaging"],
  license: "MIT",
  trust: "catalog",
  releases,
  installed,
});

const star = {
  id: "star-counter",
  name: "Star counter",
  version: "1.2.0",
  previousVersion: "1.1.0",
  license: "MIT",
  repository: "https://github.com/someone/star-counter",
  trust: "catalog",
  enabled: true,
  state: { state: "running", crashes: 0 },
  scope: "read",
  permissions: { network: true, frameStream: false, devices: ["camera"], routes: [] },
  granted: { network: true, frameStream: false, devices: ["camera"] },
  extensions: { instructions: [{ kind: "count", name: "Count stars", description: "" }], triggers: [], settings: false, panels: 0 },
  health: { ok: true },
  inUse: false,
};
const job = (state: string, error?: object) => ({ id: "j1", kind: "plugin.update", state, progress: {}, resources: [], ...(error ? { error } : {}) });

async function setup(route: (call: Call) => Response | undefined = () => undefined, scope = "admin", plugins = [star]) {
  fakeSocket();
  const calls = fakeFetch((call) => {
    const own = route(call);
    if (own) return own;
    const { path } = call;
    if (path === "/plugins") return json({ items: plugins });
    if (path === "/plugins/catalog") {
      const entries = [entry("star-counter", [release("1.2.0"), release("1.10.0"), release("2.0.0", false)], "1.2.0"), entry("sky-quality")];
      return json({ cached: true, verified: true, url: "https://example.org", generatedAt: "2026-12-20T10:00:00Z", entries });
    }
    if (path === "/system/info") return json({ apiVersion: "1.0.0", instance: { name: "a" } });
    if (path === "/system/capabilities") return json({ pluginsAvailable: true });
    if (path === "/system/principal") return json({ scope });
    return json({ items: [] });
  });
  await session.refresh();
  render(Plugins);
  return calls;
}

afterEach(async () => {
  cleanup();
  await session.logout();
  vi.unstubAllGlobals();
});

describe("plugin versions, search and files", () => {
  it("orders semantic versions", () => {
    expect(isNewer("1.10.0", "1.9.9")).toBe(true);
    expect(isNewer("1.0.0", "1.0.0")).toBe(false);
    expect(isNewer("1.0.0", "1.0.0-beta.2")).toBe(true);
    expect(isNewer("1.0.0-beta.10", "1.0.0-beta.2")).toBe(true);
    expect(isNewer("1.0.0-beta", "1.0.0")).toBe(false);
    expect(newest(entry("a", [release("1.0.0"), release("1.2.0"), release("3.0.0", false)]))?.version).toBe("1.2.0");
    expect(newest(entry("a", [release("3.0.0", false)]))).toBeUndefined();
  });

  it("wants every word and tells the two files apart", () => {
    expect(matches(entry("a"), " STARS imaging ")).toBe(true);
    expect(matches(entry("a"), "stars focuser")).toBe(false);
    const files = ["a-1.0.0.tar.gz.minisig", "a-1.0.0.tar.gz"].map((name) => new File(["x"], name));
    expect(sortFiles(files)).toEqual({ archive: files[1], signature: files[0] });
    expect(sortFiles([new File(["x"], "photo.jpg")])).toEqual({});
  });
});

describe("plugin page", () => {
  it("offers an update and shows why it failed", async () => {
    const calls = await setup(({ path }) =>
      path === "/plugins/star-counter/update"
        ? json(job("failed", { status: 422, title: "x", reason: "plugin-signature-invalid" }), 202)
        : undefined,
    );
    expect(await screen.findByText("Version 1.10.0 is available.")).toBeTruthy();
    await fireEvent.click(screen.getByRole("button", { name: "Update: Star counter" }));
    expect(await screen.findByText("The plugin's signature is missing or not valid.")).toBeTruthy();
    expect(calls.some((c) => c.method === "POST" && c.path === "/plugins/star-counter/update")).toBe(true);
  });

  it("installs from the catalogue; a refused question is no error", async () => {
    await setup(({ path, method }) => (method === "POST" && path === "/plugins/install" ? json(job("cancelled"), 202) : undefined));
    await fireEvent.click(await screen.findByRole("button", { name: "Install version 1.0.0: sky-quality" }));
    expect(await screen.findByText("Cancelled. Nothing was changed.")).toBeTruthy();
  });

  it("changes nothing without the rights or while a sequence uses the plugin", async () => {
    await setup(undefined, "read", [{ ...star, inUse: true }]);
    const button = await screen.findByRole("button", { name: "Turn off: Star counter" });
    expect(button.getAttribute("aria-disabled")).toBe("true");
  });
});
