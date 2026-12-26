// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
import { afterEach, beforeEach, expect, it, vi } from "vitest";

const KEY = "ferrosky.token";

function shell(store: Map<string, string>, broken = false) {
  vi.stubGlobal("Capacitor", {
    getPlatform: () => "android",
    nativePromise: async (_plugin: string, method: string, { name, value }: { name: string; value?: string }) => {
      if (broken) throw new Error("no key store");
      if (method === "get") return { value: store.get(name) ?? null };
      if (value === undefined) store.delete(name);
      else store.set(name, value);
      return {};
    },
  });
}

beforeEach(() => {
  vi.resetModules();
  localStorage.clear();
});
afterEach(() => vi.unstubAllGlobals());

it("uses the browser's storage without a shell", async () => {
  const secret = await import("./secret");
  await secret.openSecrets();
  secret.storeToken("a");
  expect(localStorage.getItem(KEY)).toBe("a");
  expect(secret.loadToken()).toBe("a");
});

it("moves an old token into the key store and leaves no copy", async () => {
  const store = new Map<string, string>();
  shell(store);
  localStorage.setItem(KEY, "old");
  const secret = await import("./secret");
  await secret.openSecrets();
  expect(secret.loadToken()).toBe("old");
  expect(store.get(KEY)).toBe("old");
  expect(localStorage.getItem(KEY)).toBeNull();
});

it("writes and removes only in the key store", async () => {
  const store = new Map([[KEY, "first"]]);
  shell(store);
  const secret = await import("./secret");
  await secret.openSecrets();
  expect(secret.loadToken()).toBe("first");
  secret.storeToken("second");
  await vi.waitFor(() => expect(store.get(KEY)).toBe("second"));
  secret.storeToken(null);
  await vi.waitFor(() => expect(store.has(KEY)).toBe(false));
  expect(secret.loadToken()).toBeNull();
  expect(localStorage.getItem(KEY)).toBeNull();
});

it("keeps working when the key store fails", async () => {
  shell(new Map(), true);
  const secret = await import("./secret");
  await secret.openSecrets();
  secret.storeToken("a");
  expect(secret.loadToken()).toBe("a");
});
