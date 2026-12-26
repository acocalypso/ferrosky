// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
import { expect, it, vi } from "vitest";

const get = vi.hoisted(() => vi.fn());
vi.mock("$core/api", async (original) => ({ ...(await original<typeof import("$core/api")>()), api: { GET: get }, unwrap: (answer: unknown) => answer }));

import { loadLayer, packKey, type Pack } from "./data";
import { merged } from "./settings.svelte";
import { lineOf, titleOf, typeName } from "./names";

const pack = { id: "dso", version: "1", sourceSha256: "aa", objectCount: 2 } as unknown as Pack;

it("knows a pack by its version, source and size", () => {
  expect(packKey(pack)).toBe(packKey({ ...pack }));
  for (const change of [{ version: "2" }, { sourceSha256: "bb" }, { objectCount: 3 }]) expect(packKey({ ...pack, ...change })).not.toBe(packKey(pack));
});

it("loads from the daemon when the browser keeps nothing", async () => {
  // jsdom has no IndexedDB, like a browser that refuses storage.
  get.mockResolvedValue({ objects: [{ id: "M31" }] });
  await expect(loadLayer(pack, new AbortController().signal)).resolves.toEqual({ objects: [{ id: "M31" }] });
  expect(get.mock.calls[0]?.[0]).toBe("/catalog/export/{layer}");
});

it("takes over known settings of the right kind only", () => {
  const fresh = merged(null);
  expect(merged("broken")).toEqual(fresh);
  expect(merged("[]")).toEqual(fresh);
  const read = merged(
    JSON.stringify({ grid: true, comets: "yes", rotation: 12, columns: null, types: ["galaxy"], sources: [1], starLimit: 7, landscape: "guereins", second: { widthPx: 1 }, other: 1 }),
  );
  expect(read).toEqual({ ...fresh, grid: true, rotation: 12, types: ["galaxy"], starLimit: 7 });
});

it("names objects by title and number", () => {
  expect(titleOf({ id: "M31", name: "Andromeda Galaxy" } as Parameters<typeof titleOf>[0])).toEqual({ title: "Andromeda Galaxy", number: "M31" });
  expect(lineOf({ id: "NGC1", name: "NGC1" } as Parameters<typeof lineOf>[0])).toBe("NGC1");
  expect(titleOf({ id: "solar-system:moon", name: "Moon" } as Parameters<typeof titleOf>[0]).number).toBe("");
  expect(typeName(undefined)).toBe("");
  expect(typeName("Something new")).toBe("Something new");
});
